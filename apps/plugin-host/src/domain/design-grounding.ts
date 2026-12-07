import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import WebSocket from "ws";
import { DesignGroundingSchema, fillCommandPlaceholders, splitCommandLine } from "@autopilot/contracts";
import type {
  DesignArtifact,
  DesignContext,
  DesignCurrentState,
  DesignGrounding,
  DesignGroundingComponent,
  DesignGroundingConvention,
  DesignGroundingMissing,
  DesignGroundingProvenance,
  DesignGroundingScreen,
  DesignGroundingToken,
  DesignIntent,
  DesignProposalImpact,
  DesignStage,
  WorkspaceCheckout,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { attachmentPayloads } from "./attachments";
import { newId } from "./ids";
import { checkoutProvisioner, WORKSPACE_EXEC_TIMEOUT_MS, type CheckoutLeases, type VerifyRuntime } from "./checkout-provisioning";
import { projectPlaybook } from "./project-playbook";
import { forgeBranchTip, sealedForgeAccess } from "./providers";
import { pngProblem } from "./png-evidence";

type Row = Record<string, any>;

/** The read-only slice of a repository a grounding pass needs. */
export interface DesignGroundingRepoReader {
  revParse(repoPath: string, ref: string): Promise<string>;
  hasRef?(repoPath: string, ref: string): Promise<boolean>;
  listTree?(repoPath: string, ref: string): Promise<string[]>;
  readFileAt?(repoPath: string, ref: string, filePath: string): Promise<string>;
}

/** A screenshot backend. The production one drives headless Chrome over CDP. */
export interface DesignGroundingScreenCapture {
  capture(input: {
    url: string;
    outFile: string;
    width?: number;
    height?: number;
    timeoutMs?: number;
    /** UI steps for state-routed apps that have no per-screen URL. */
    clicks?: string[];
  }): Promise<void>;
  describe?(): string;
  /**
   * False when the backend renders the product itself (a native app run from a
   * command) and so needs no running product URL. Defaults to true.
   */
  needsUrl?: boolean;
}

export interface DesignGroundingCollector {
  collect(input: {
    projectId: string;
    reviewId: string;
    title: string;
    intent: DesignIntent;
    context: DesignContext;
    runtimeCommit?: string | null;
  }): Promise<DesignGrounding>;
}

export interface DesignGroundingCollectorOptions {
  db: Db;
  repos: DesignGroundingRepoReader;
  /** The running product; null disables screenshot capture honestly. */
  runtimeUrl?: string | null;
  runtimeCommit?: string | null;
  capture?: DesignGroundingScreenCapture | null;
  /** The connected computers a playbook capture can run on, in a checkout recorded there. */
  runtimes?: CaptureRuntimes | null;
}

/**
 * The slice of the worker hub a playbook capture needs to run on a connected
 * computer: which approved runtimes are online, `workspace.exec`, and the
 * leases under which one prepares a checkout it does not have.
 */
export interface CaptureRuntimes {
  verifyRuntimes?(): Promise<Array<Pick<VerifyRuntime, "runtimeId" | "name"> & Partial<VerifyRuntime>>>;
  checkoutLeases?: CheckoutLeases;
  execInWorkspace?(input: {
    runtimeId?: string | null;
    workstreamId: string;
    action: "capture";
    command: string;
    workspace?: string;
    workspaceOnRuntime?: boolean;
    route?: string;
    timeoutMs?: number;
    checkout?: WorkspaceCheckout;
  }): Promise<{ ok: boolean; detail: string; output?: string; screenshot?: { data: string } }>;
}

const SCREEN_WIDTH = 1440;
const SCREEN_HEIGHT = 900;
const MAX_TREE_FILES = 20000;

// The projection is product-agnostic: set these to the product a design pass
// is grounding. They are deliberately unset by default, so a pass with no
// sources reports missing evidence instead of assuming a client that may have
// been removed or may not be the product under design.
function configuredSource(name: string): string {
  return process.env[name]?.trim() ?? "";
}

const CONVENTION_SIGNALS: Array<{ name: string; test: (source: string) => string | null }> = [
  {
    name: "Primary and secondary actions use the shared .btn variants",
    test: (source) =>
      /className=(?:"|'|\{`)[^"'`]*\bbtn\b/.test(source)
        ? "Uses .btn with primary/tiny variants rather than a bespoke button."
        : null,
  },
  {
    name: "Tabs use .tabs-strip with role=tab",
    test: (source) =>
      source.includes("tabs-strip") ? "Uses the shared tab strip and aria-selected." : null,
  },
  {
    name: "Ticket and detail sections use .task-page-panel",
    test: (source) =>
      source.includes("task-page-panel") ? "Groups ticket sections in .task-page-panel." : null,
  },
  {
    name: "Status is text plus a .status-dot, never colour alone",
    test: (source) =>
      source.includes("status-dot") ? "Pairs a .status-dot with a text label." : null,
  },
  {
    name: "Errors surface through .banner with role=alert",
    test: (source) =>
      source.includes("banner") ? "Shows errors and notices in the shared .banner." : null,
  },
  {
    name: "Empty states use .empty-note",
    test: (source) =>
      source.includes("empty-note") ? "Explains an empty surface with .empty-note." : null,
  },
  {
    name: "Secondary copy uses .hint",
    test: (source) =>
      /className=(?:"|'|\{`)[^"'`]*\bhint\b/.test(source)
        ? "Keeps supporting copy in .hint rather than new type styles."
        : null,
  },
  {
    name: "Badges use .tag and .pill",
    test: (source) =>
      /className=(?:"|'|\{`)[^"'`]*\b(?:tag|pill)\b/.test(source)
        ? "Uses .tag/.pill for compact status labels."
        : null,
  },
];

function parseJson(value: unknown): any {
  if (value == null) return {};
  if (typeof value === "string") {
    try {
      return JSON.parse(value);
    } catch {
      return {};
    }
  }
  return value;
}

function unique(values: string[]): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const value of values) {
    const trimmed = String(value ?? "").trim();
    const key = trimmed.toLowerCase();
    if (!key || seen.has(key)) continue;
    seen.add(key);
    out.push(trimmed);
  }
  return out;
}

function slug(value: string): string {
  return (
    value
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, "-")
      .replace(/^-+|-+$/g, "")
      .slice(0, 60) || "screen"
  );
}

function shortCommit(commit: string): string {
  return commit.slice(0, 7);
}

/**
 * Parse a persisted grounding pack.
 *
 * An older review has `{}` (the additive default) and is reported as "not
 * captured yet"; a corrupted row is ignored rather than rendered as evidence.
 */
export function normalizeDesignGrounding(value: unknown): DesignGrounding | null {
  const raw = parseJson(value);
  if (!raw || typeof raw !== "object" || Object.keys(raw).length === 0) return null;
  const parsed = DesignGroundingSchema.safeParse(raw);
  return parsed.success ? parsed.data : null;
}

/** A deterministic pack for the case where nothing can be captured. */
export function unavailableDesignGrounding(
  input: { title: string; context: DesignContext },
  missing: DesignGroundingMissing[],
  notes: string[] = [],
): DesignGrounding {
  return {
    status: "unavailable",
    provenance: null,
    requestedScreens: [],
    screens: [],
    components: [],
    tokens: [],
    conventions: [],
    missing,
    provisional: true,
    notes: unique([...notes, `Grounding was not captured for "${input.title}".`]),
  };
}

/**
 * The screens a design pass asks for.
 *
 * A route ("/projects") is capturable. A named state ("empty cart") without a
 * route is not; it becomes an explicit missing entry instead of a screenshot of
 * some other screen with the state's name attached.
 */
export interface RequestedGroundingScreen {
  name: string;
  route: string;
  /** Button labels to click after navigating; supports state-routed apps. */
  clicks: string[];
  missing: DesignGroundingMissing | null;
}

/** Parse an optional trailing click recipe: `name -> /route [Design > Open]`. */
function splitClickRecipe(value: string): { route: string; clicks: string[] } {
  const match = /\[([^\]]+)\]\s*$/.exec(value);
  if (!match) return { route: value, clicks: [] };
  return {
    route: value.slice(0, match.index).trim(),
    clicks: match[1]!.split(">").map((step) => step.trim()).filter(Boolean),
  };
}

export function requestedGroundingScreens(context: DesignContext): RequestedGroundingScreen[] {
  const out: RequestedGroundingScreen[] = [];
  const seen = new Set<string>();
  const add = (name: string, route: string, clicks: string[], missing: DesignGroundingMissing | null) => {
    const key = `${name.toLowerCase()}|${route}|${clicks.join(">").toLowerCase()}`;
    if (seen.has(key)) return;
    seen.add(key);
    out.push({ name, route, clicks, missing });
  };

  for (const entry of context.screens) {
    const value = entry.trim();
    if (!value) continue;
    if (/^(https?:\/\/|\/)/.test(value)) {
      const parsed = splitClickRecipe(value);
      add(parsed.route, parsed.route, parsed.clicks, null);
      continue;
    }
    const split = /^(.+?)\s*(?:->|:|\|)\s*(\/.*|https?:\/\/.*)$/.exec(value);
    if (split) {
      const parsed = splitClickRecipe(split[2]!.trim());
      add(split[1]!.trim() || parsed.route, parsed.route, parsed.clicks, null);
      continue;
    }
    add(
      value,
      "",
      [],
      {
        kind: "screen",
        detail: `Screen "${value}" has no route or URL, so it could not be captured. Name a route for it (for example "${value} -> /settings").`,
      },
    );
  }

  if (context.route.trim()) {
    const parsed = splitClickRecipe(context.route.trim());
    add("Current route", parsed.route, parsed.clicks, null);
  }

  if (out.length === 0) {
    add("Product entry point", "/", [], null);
  }
  return out;
}

function resolveRuntimeUrl(runtimeUrl: string | null | undefined): string | null {
  const value = String(runtimeUrl ?? "").trim();
  return value || null;
}

function screenUrl(runtimeUrl: string, route: string): string {
  if (/^https?:\/\//i.test(route)) return route;
  const base = runtimeUrl.replace(/\/+$/, "");
  return `${base}${route.startsWith("/") ? route : `/${route}`}`;
}

export function pngSizeError(buffer: Buffer): string | null {
  return pngProblem(buffer);
}

async function insertGroundingAttachment(
  db: Db,
  input: { name: string; base64: string; size: number },
): Promise<{ id: string; url: string }> {
  const id = newId("att");
  await db.rows(
    `insert into attachments (id, workstream_id, task_id, run_id, name, mime_type, size, data)
     values ($1,null,null,null,$2,'image/png',$3,$4)`,
    [id, input.name.slice(0, 200), input.size, input.base64],
  );
  return { id, url: `/api/attachments/${encodeURIComponent(id)}` };
}

function inventoryTokens(css: string, source: string): DesignGroundingToken[] {
  const root = /:root\s*\{([\s\S]*?)\}/i.exec(css)?.[1] ?? css;
  const tokens: DesignGroundingToken[] = [];
  const seen = new Set<string>();
  for (const match of root.matchAll(/(--[a-z0-9-]+)\s*:\s*([^;}\n]+);/gi)) {
    const name = match[1]!.trim();
    if (seen.has(name)) continue;
    seen.add(name);
    tokens.push({
      name,
      value: match[2]!.trim().slice(0, 500),
      source,
    });
  }
  return tokens;
}

function componentNameFromPath(file: string): string {
  return path.basename(file).replace(/\.(tsx|ts|jsx|js|rs)$/i, "");
}

/**
 * Where a product keeps its components and tokens when nothing is configured.
 * A design pass must not depend on an operator setting environment variables
 * before the designer can see the product, so the pack looks for the usual
 * layouts (a `components` directory, a Rust `ui/src` crate, a tokens or theme
 * stylesheet) in the tree itself. Configuration still wins when it is set.
 */
const AUTO_COMPONENT_FILE = /(?:^|\/)(?:components|ui\/src)\/[^/]+\.(?:tsx|rs)$/i;
const AUTO_COMPONENT_SKIP = /(?:^|\/)(?:lib|mod|main|theme|tests?)\.rs$|\.(?:test|spec)\.tsx$/i;
const AUTO_TOKEN_FILE = /(?:tokens?|theme|styles?|variables)\.css$/i;

export function discoverComponentFiles(tree: string[]): string[] {
  return tree.filter((file) => AUTO_COMPONENT_FILE.test(file) && !AUTO_COMPONENT_SKIP.test(file) && !file.includes("node_modules/"));
}

export function discoverTokenSource(tree: string[]): string {
  const candidates = tree.filter((file) => AUTO_TOKEN_FILE.test(file) && !file.includes("node_modules/"));
  const preferred = candidates.find((file) => /tokens?\.css$/i.test(file)) ?? candidates[0];
  return preferred ?? "";
}

function normalizeName(value: string): string {
  return value.toLowerCase().replace(/[^a-z0-9]/g, "");
}

function appShellComponents(appSource: string): string[] {
  const names: string[] = [];
  for (const match of appSource.matchAll(/from\s+["']\.\/components\/([A-Za-z0-9_]+)["']/g)) {
    names.push(match[1]!);
  }
  return unique(names);
}

/**
 * Read the current product at a commit.
 *
 * This is intentionally a projection over existing sources, not a component
 * registry: names and paths are what the repository contains, and tokens are
 * what the stylesheet declares.
 */
async function collectInventory(
  repos: DesignGroundingRepoReader,
  repoPath: string,
  commit: string,
  context: DesignContext,
): Promise<{
  components: DesignGroundingComponent[];
  tokens: DesignGroundingToken[];
  conventions: DesignGroundingConvention[];
  missing: DesignGroundingMissing[];
  notes: string[];
}> {
  const missing: DesignGroundingMissing[] = [];
  const notes: string[] = [];
  const components: DesignGroundingComponent[] = [];
  const tokens: DesignGroundingToken[] = [];
  const conventions: DesignGroundingConvention[] = [];

  if (!repos.listTree || !repos.readFileAt) {
    missing.push({
      kind: "component",
      detail: "The repository reader does not support reading a tree at a commit, so no component inventory was captured.",
    });
    missing.push({
      kind: "token",
      detail: "The repository reader does not support reading a tree at a commit, so no token inventory was captured.",
    });
    return { components, tokens, conventions, missing, notes };
  }

  let tree: string[];
  try {
    tree = await repos.listTree(repoPath, commit);
  } catch (err) {
    missing.push({
      kind: "component",
      detail: `The repository tree at ${shortCommit(commit)} could not be read: ${err instanceof Error ? err.message : String(err)}`,
    });
    missing.push({
      kind: "token",
      detail: `The repository tree at ${shortCommit(commit)} could not be read, so tokens were not captured.`,
    });
    return { components, tokens, conventions, missing, notes };
  }

  const capped = tree.slice(0, MAX_TREE_FILES);
  const tokenSource = configuredSource("AUTOPILOT_GROUNDING_TOKEN_SOURCE") || discoverTokenSource(capped);
  const appShellSource = configuredSource("AUTOPILOT_GROUNDING_APP_SOURCE");
  const componentDir = configuredSource("AUTOPILOT_GROUNDING_COMPONENT_DIR");
  const componentFiles = componentDir
    ? capped.filter((file) => file.startsWith(`${componentDir}/`) && /\.tsx$/i.test(file))
    : discoverComponentFiles(capped);

  const declared = new Set(context.components.map(normalizeName).filter(Boolean));
  const selected = new Set<string>();
  for (const file of componentFiles) {
    if (declared.has(normalizeName(componentNameFromPath(file)))) selected.add(file);
  }

  if (selected.size === 0) {
    let appSource = "";
    if (appShellSource) {
      try {
        appSource = await repos.readFileAt(repoPath, commit, appShellSource);
      } catch {
        /* reported below */
      }
    }
    for (const name of appShellComponents(appSource)) {
      const file = componentFiles.find((candidate) => componentNameFromPath(candidate) === name);
      if (file) selected.add(file);
    }
    if (selected.size === 0) {
      for (const file of componentFiles.slice(0, 60)) selected.add(file);
    }
    if (appSource) {
      missing.push({
        kind: "component",
        detail:
          context.components.length > 0
            ? `None of the named components (${context.components.join(", ")}) were found at ${shortCommit(commit)}; the inventory covers the app shell instead.`
            : "No components were named on the ticket; the inventory covers the app shell only.",
      });
    }
  }

  const sources: Array<{ file: string; source: string }> = [];
  for (const file of selected) {
    try {
      sources.push({ file, source: await repos.readFileAt(repoPath, commit, file) });
    } catch {
      missing.push({
        kind: "component",
        detail: `Component ${componentNameFromPath(file)} was in the tree but could not be read at ${shortCommit(commit)}.`,
      });
    }
  }

  for (const { file, source } of sources) {
    components.push({ name: componentNameFromPath(file), path: file });
    for (const signal of CONVENTION_SIGNALS) {
      const evidence = signal.test(source);
      if (!evidence) continue;
      conventions.push({ name: signal.name, evidence: `${file}: ${evidence}` });
    }
  }

  if (components.length === 0) {
    missing.push({
      kind: "component",
      detail: componentDir
        ? `No components could be inventoried under ${componentDir} at ${shortCommit(commit)}.`
        : "No component directory is configured and none was found in the repository tree, so no component inventory was captured.",
    });
  }

  if (!tokenSource) {
    missing.push({
      kind: "token",
      detail: "No token source is configured, so no token inventory was captured.",
    });
  } else {
    try {
      const css = await repos.readFileAt(repoPath, commit, tokenSource);
      tokens.push(...inventoryTokens(css, tokenSource));
    } catch {
      missing.push({
        kind: "token",
        detail: `The token source ${tokenSource} could not be read at ${shortCommit(commit)}.`,
      });
    }
    if (tokens.length === 0 && !missing.some((entry) => entry.kind === "token")) {
      missing.push({
        kind: "token",
        detail: `No design tokens were found in ${tokenSource} at ${shortCommit(commit)}.`,
      });
    }
  }

  const dedupedConventions = new Map<string, DesignGroundingConvention>();
  for (const convention of conventions) {
    if (!dedupedConventions.has(convention.name)) dedupedConventions.set(convention.name, convention);
  }
  if (dedupedConventions.size === 0) {
    missing.push({
      kind: "convention",
      detail: `No layout or interaction conventions were observed in the scoped components at ${shortCommit(commit)}.`,
    });
  }

  if (tree.length > capped.length) {
    notes.push(`The repository tree was capped at ${MAX_TREE_FILES} files for inventory.`);
  }
  return {
    components: components.slice(0, 200),
    tokens: tokens.slice(0, 300),
    conventions: [...dedupedConventions.values()].slice(0, 100),
    missing,
    notes,
  };
}

/** Resolve the primary repository's merged default-branch commit. */
async function resolveCommit(
  repos: DesignGroundingRepoReader,
  row: Row,
): Promise<{ provenance: DesignGroundingProvenance; repoPath: string } | { missing: DesignGroundingMissing[] }> {
  const repoPath = String(row.mirror_path ?? "").trim();
  const defaultBranch = String(row.default_branch ?? "main").trim() || "main";
  const remoteUrl = row.remote_url == null ? null : String(row.remote_url);
  const missing: DesignGroundingMissing[] = [];

  if (!repoPath) {
    return {
      missing: [
        {
          kind: "commit",
          detail: "The project has no repository checkout, so no merged commit could be named.",
        },
      ],
    };
  }

  const candidates = remoteUrl
    ? [`refs/remotes/origin/${defaultBranch}`, `refs/heads/${defaultBranch}`, "HEAD"]
    : [`refs/heads/${defaultBranch}`, "HEAD"];

  let ref: string | null = null;
  let commit: string | null = null;
  for (const candidate of candidates) {
    try {
      if (repos.hasRef && !(await repos.hasRef(repoPath, candidate))) continue;
      commit = await repos.revParse(repoPath, candidate);
      ref = candidate;
      break;
    } catch {
      /* try the next ref */
    }
  }

  if (!commit || !ref) {
    return {
      missing: [
        {
          kind: "commit",
          detail: `The merged commit for ${remoteUrl ?? "the local repository"} (${defaultBranch}) could not be resolved.`,
        },
      ],
    };
  }

  return {
    provenance: {
      repository: {
        id: String(row.id),
        name: String(row.name ?? row.id),
        remoteUrl,
        defaultBranch,
      },
      ref,
      commit,
      shortCommit: shortCommit(commit),
      capturedAt: new Date().toISOString(),
      runtimeUrl: null,
      runtimeCommit: null,
      commitMatchesRuntime: null,
    },
    repoPath,
  };
}

function summarizeGrounding(grounding: DesignGrounding): string {
  const provenance = grounding.provenance;
  const where = provenance
    ? `${provenance.repository.name} at ${provenance.shortCommit} (${provenance.ref})`
    : "no named commit";
  const screens = grounding.screens.filter((screen) => screen.captured).length;
  const parts = [
    `Current state from ${where}.`,
    `${screens} screenshot${screens === 1 ? "" : "s"}.`,
    `${grounding.components.length} component${grounding.components.length === 1 ? "" : "s"}, ${grounding.tokens.length} token${grounding.tokens.length === 1 ? "" : "s"}, ${grounding.conventions.length} convention${grounding.conventions.length === 1 ? "" : "s"}.`,
  ];
  if (grounding.missing.length > 0) parts.push(`${grounding.missing.length} item(s) could not be captured.`);
  if (grounding.provisional) parts.push("The proposal is provisional.");
  return parts.join(" ");
}

/** Build the deterministic missing pack used when no collector is available. */
function missingCollectorGrounding(input: {
  title: string;
  context: DesignContext;
}): DesignGrounding {
  const requested = requestedGroundingScreens(input.context);
  return {
    status: "unavailable",
    provenance: null,
    requestedScreens: requested.map(({ name, route }) => ({ name, route })),
    screens: requested.map(({ name, route, missing }) => ({
      id: `screen-${slug(name)}-${slug(route || "no-route")}`,
      name,
      route,
      url: null,
      attachmentId: null,
      alt: `${name} at ${route || "an unnamed route"}`,
      captured: false,
      missingReason: missing?.detail ?? "No screenshot backend was available for this pass.",
    })),
    components: [],
    tokens: [],
    conventions: [],
    missing: [
      {
        kind: "commit",
        detail:
          "No current-product grounding was captured: the design pass did not have a repository commit to name.",
      },
      ...requested.map(({ name, route, missing }) => ({
        kind: "screen" as const,
        detail: missing?.detail ?? `Screen "${name}" could not be captured.`,
        ...(route ? { route } : {}),
      })),
      {
        kind: "component",
        detail: "No component, token or convention inventory was captured.",
      },
    ],
    provisional: true,
    notes: [
      "This artifact names what is missing instead of inventing the current UI. Start the pass with a repository and a reachable product URL to ground it.",
    ],
  };
}

/**
 * Build the collector used by the control plane.
 *
 * A screenshot is only taken when a named commit exists, so an unscoped or
 * unversioned capture can never masquerade as grounding. Every failure becomes
 * a `missing` entry with the exact reason.
 */
export function createDesignGroundingCollector(
  options: DesignGroundingCollectorOptions,
): DesignGroundingCollector {
  const { db, repos } = options;

  return {
    async collect(input) {
      const requested = requestedGroundingScreens(input.context);
      const runtimeUrl = resolveRuntimeUrl(options.runtimeUrl);
      const runtimeCommit = options.runtimeCommit?.trim() || null;
      const repo = await db.one<Row>(
        `select id, name, remote_url, source_path, mirror_path, default_branch
           from repos where project_id = $1
          order by sort_order asc, created_at asc limit 1`,
        [input.projectId],
      );

      if (!repo) {
        return {
          ...missingCollectorGrounding(input),
          requestedScreens: requested.map(({ name, route }) => ({ name, route })),
          missing: [
            {
              kind: "commit",
              detail:
                "This project has no repository, so no merged commit could be named for the current screens.",
            },
            ...requested.map(({ name, route, missing }) => ({
              kind: "screen" as const,
              detail: missing?.detail ?? `Screen "${name}" could not be captured.`,
              ...(route ? { route } : {}),
            })),
            { kind: "component", detail: "No component, token or convention inventory was captured." },
          ],
        };
      }

      const resolved = await resolveCommit(repos, repo);
      if ("missing" in resolved) {
        return {
          ...missingCollectorGrounding(input),
          requestedScreens: requested.map(({ name, route }) => ({ name, route })),
          missing: [
            ...resolved.missing,
            ...requested.map(({ name, route, missing }) => ({
              kind: "screen" as const,
              detail: missing?.detail ?? `Screen "${name}" could not be captured without a named commit.`,
              ...(route ? { route } : {}),
            })),
            { kind: "component", detail: "No component, token or convention inventory was captured." },
          ],
        };
      }

      const { provenance, repoPath } = resolved;
      const fromPlaybook = await playbookScreenCapture(db, input.projectId, repo, options.runtimes);
      const capture = fromPlaybook?.capture ?? options.capture;
      const captureMissing = fromPlaybook?.missing ?? null;
      const inventory = await collectInventory(repos, repoPath, provenance.commit, input.context);
      const missing: DesignGroundingMissing[] = [...inventory.missing];
      const notes: string[] = [...inventory.notes];
      const screens: DesignGroundingScreen[] = [];

      const needsUrl = capture?.needsUrl !== false;
      if (captureMissing) missing.push({ kind: "runtime", detail: captureMissing });
      if (needsUrl && !runtimeUrl) {
        missing.push({
          kind: "runtime",
          detail:
            "No way to screenshot the product is configured, so no screenshots could be captured. Add a screenshot command to the project's playbook (any app, native or web).",
        });
      } else if (!capture) {
        missing.push({
          kind: "runtime",
          detail:
            "No screenshot backend is available in this environment, so no screenshots could be captured.",
        });
      }

      const captured = Boolean(capture && (runtimeUrl || !needsUrl));
      if (captured) {
        const dir = await mkdtemp(path.join(os.tmpdir(), "autopilot-grounding-"));
        try {
          for (const screen of requested) {
            const id = `screen-${slug(screen.name)}-${slug(screen.route || "no-route")}`;
            if (screen.missing) {
              missing.push(screen.missing);
              screens.push({
                id,
                name: screen.name,
                route: screen.route,
                url: null,
                attachmentId: null,
                alt: `${screen.name} at ${screen.route || "an unnamed route"}`,
                captured: false,
                missingReason: screen.missing.detail,
                ...(screen.clicks.length ? { clicks: screen.clicks } : {}),
              });
              continue;
            }
            const url = runtimeUrl ? screenUrl(runtimeUrl, screen.route) : screen.route;
            const outFile = path.join(dir, `${slug(screen.name)}.png`);
            try {
              await capture!.capture({
                url,
                outFile,
                width: SCREEN_WIDTH,
                height: SCREEN_HEIGHT,
                clicks: screen.clicks,
              });
              const buffer = await readFile(outFile);
              const formatProblem = pngSizeError(buffer);
              if (formatProblem) throw new Error(formatProblem);
              const attachment = await insertGroundingAttachment(db, {
                name: `${slug(screen.name)}-${provenance.shortCommit}.png`,
                base64: buffer.toString("base64"),
                size: buffer.length,
              });
              screens.push({
                id,
                name: screen.name,
                route: screen.route,
                url: attachment.url,
                attachmentId: attachment.id,
                alt: `${screen.name} at ${screen.route} from ${provenance.repository.name} @ ${provenance.shortCommit}`,
                captured: true,
                missingReason: null,
                ...(screen.clicks.length ? { clicks: screen.clicks } : {}),
              });
            } catch (err) {
              const detail = `Screen "${screen.name}" (${url}) could not be captured: ${err instanceof Error ? err.message : String(err)}`;
              missing.push({ kind: "screen", detail, route: screen.route });
              screens.push({
                id,
                name: screen.name,
                route: screen.route,
                url: null,
                attachmentId: null,
                alt: `${screen.name} at ${screen.route}`,
                captured: false,
                missingReason: detail,
                ...(screen.clicks.length ? { clicks: screen.clicks } : {}),
              });
            }
          }
        } finally {
          await rm(dir, { recursive: true, force: true }).catch(() => undefined);
        }
      } else {
        for (const screen of requested) {
          const detail =
            screen.missing?.detail ??
            (!runtimeUrl
              ? `Screen "${screen.name}" could not be captured because the product URL is not configured.`
              : `Screen "${screen.name}" could not be captured because no screenshot backend is available.`);
          if (!screen.missing) missing.push({ kind: "screen", detail, ...(screen.route ? { route: screen.route } : {}) });
          screens.push({
            id: `screen-${slug(screen.name)}-${slug(screen.route || "no-route")}`,
            name: screen.name,
            route: screen.route,
            url: null,
            attachmentId: null,
            alt: `${screen.name} at ${screen.route || "an unnamed route"}`,
            captured: false,
            missingReason: detail,
            ...(screen.clicks.length ? { clicks: screen.clicks } : {}),
          });
        }
      }

      if (input.context.screens.length === 0 && requested.every((screen) => screen.route === "/")) {
        missing.push({
          kind: "scope",
          detail:
            "No screens in scope were named on the design ticket; only the product entry point was requested. Name the screens or routes this feature touches.",
        });
      }

      const unmatchedDeclared = input.context.components.filter(
        (name) =>
          !inventory.components.some(
            (component) => normalizeName(component.name) === normalizeName(name),
          ),
      );
      for (const name of unmatchedDeclared) {
        missing.push({
          kind: "component",
          detail: `The ticket named component "${name}", but it was not found at ${provenance.shortCommit}.`,
        });
      }

      const commitMatchesRuntime =
        runtimeCommit && provenance.commit ? runtimeCommit === provenance.commit : null;
      if (!runtimeCommit) {
        missing.push({
          kind: "runtime",
          detail:
            "The running app did not report a commit, so the screenshots could not be verified against the named commit. Check GET /api/version on the running app before trusting them.",
        });
      } else if (runtimeCommit !== provenance.commit) {
        const detail = `The running app reports ${runtimeCommit.slice(0, 7)}, but the grounding commit is ${provenance.shortCommit}. The screenshots may not match the named commit; verify the running build before trusting the pack.`;
        missing.push({ kind: "runtime", detail });
        notes.push(detail);
      }

      provenance.runtimeUrl = runtimeUrl;
      provenance.runtimeCommit = runtimeCommit;
      provenance.commitMatchesRuntime = commitMatchesRuntime;

      const capturedScreens = screens.filter((screen) => screen.captured).length;
      const status =
        missing.length === 0 && capturedScreens === screens.length && capturedScreens > 0
          ? "captured"
          : capturedScreens > 0 || inventory.components.length > 0
            ? "partial"
            : "unavailable";

      return {
        status,
        provenance,
        requestedScreens: requested.map(({ name, route }) => ({ name, route })),
        screens,
        components: inventory.components,
        tokens: inventory.tokens,
        conventions: inventory.conventions,
        missing,
        provisional: status !== "captured",
        notes,
      };
    },
  };
}

/**
 * Attach or refresh the grounding pack on a review.
 *
 * A stored pack is reused for the life of the pass so every stage cites the
 * same commit. A pass with no stored pack gets a real attempt, or an explicit
 * unavailable pack when the platform has no collector.
 */
export async function ensureDesignGrounding(
  db: Db,
  reviewId: string,
  collector?: DesignGroundingCollector | null,
): Promise<DesignGrounding | null> {
  const row = await db.one<Row>(
    `select id, project_id, title, intent, context, grounding from design_reviews where id = $1`,
    [reviewId],
  );
  if (!row) return null;

  const existing = normalizeDesignGrounding(row.grounding);
  // A pack that captured nothing is not evidence worth keeping for the life of
  // the pass: a later stage retries it when a collector is available.
  if (existing && !(collector && existing.status === "unavailable")) return existing;

  const context = parseJson(row.context) as DesignContext;
  const normalizedContext: DesignContext = {
    route: typeof context.route === "string" ? context.route : "",
    components: Array.isArray(context.components) ? context.components.map(String) : [],
    screens: Array.isArray(context.screens) ? context.screens.map(String) : [],
    patterns: Array.isArray(context.patterns) ? context.patterns.map(String) : [],
    evidence: typeof context.evidence === "string" ? context.evidence : "",
  };

  let grounding: DesignGrounding;
  if (collector) {
    try {
      grounding = await collector.collect({
        projectId: String(row.project_id),
        reviewId,
        title: String(row.title),
        intent: row.intent === "iteration" ? "iteration" : "new_feature",
        context: normalizedContext,
      });
    } catch (err) {
      grounding = unavailableDesignGrounding(
        { title: String(row.title), context: normalizedContext },
        [
          {
            kind: "runtime",
            detail: `The grounding collector failed: ${err instanceof Error ? err.message : String(err)}`,
          },
        ],
        ["No current-project evidence was captured because the collector failed."],
      );
    }
  } else {
    grounding = missingCollectorGrounding({
      title: String(row.title),
      context: normalizedContext,
    });
  }

  await db.rows(`update design_reviews set grounding = $2::jsonb where id = $1`, [
    reviewId,
    JSON.stringify(grounding),
  ]);
  return grounding;
}

/* ------------------------------------------------------------------ */
/* Delivery to the model                                               */
/* ------------------------------------------------------------------ */

export type GroundingImage = { id: string; name: string; mimeType: string; size: number; data: string };

export interface GroundingDelivery {
  /** The captured screenshots, as the same image payloads a reviewer's attachments use. */
  images: GroundingImage[];
  /** Prompt text naming each attached image and any that could not be attached. */
  note: string;
}

/**
 * The grounding pack's screenshots as model input.
 *
 * A pack stores screenshots as ordinary attachments, but only the reviewer's own
 * attachments reached a design lease, so the model saw a URL in JSON and no
 * pixels. This reads the pack's captured screens through the existing
 * attachment store and says exactly which images are attached, so the prompt
 * and the artifact's provenance describe the same set. A screen that was
 * captured but cannot be read is named as missing, never dropped silently.
 */
export async function deliverDesignGrounding(
  db: Db,
  grounding: DesignGrounding | null,
  exclude: ReadonlySet<string> = new Set(),
): Promise<GroundingDelivery> {
  if (!grounding) {
    return {
      images: [],
      note: "\nCurrent-product grounding: NONE. No screenshots or references were supplied. Any proposal is provisional and must say it is not based on the current app; do not present invented UI as existing.",
    };
  }
  const captured = grounding.screens.filter((screen) => screen.captured && screen.attachmentId);
  const ids = captured.map((screen) => String(screen.attachmentId)).filter((id) => !exclude.has(id));
  const payloads = await attachmentPayloads(db, ids);
  const byId = new Map(payloads.map((payload) => [payload.id, payload]));
  const lines: string[] = [];
  const unreadable: string[] = [];
  for (const screen of captured) {
    const id = String(screen.attachmentId);
    const payload = byId.get(id);
    if (payload) lines.push(`- image "${payload.name}": ${screen.name} (${screen.route}) at ${grounding.provenance?.shortCommit ?? "unknown commit"}`);
    else if (!exclude.has(id)) unreadable.push(`${screen.name} (${screen.route})`);
  }
  const missing = [
    ...grounding.missing.map((entry) => entry.detail),
    ...unreadable.map((name) => `Screenshot for ${name} was captured but could not be read from storage, so it is not attached.`),
  ];
  const provisional = grounding.provisional || unreadable.length > 0;
  const note = [
    `\nCurrent-product grounding (commit ${grounding.provenance?.commit ?? "unknown"}). Attached screenshots of the current app, in order:`,
    lines.length ? lines.join("\n") : "- none attached",
    `Existing components, tokens and conventions are in the grounding pack in the context JSON; reuse them.`,
    missing.length ? `Missing grounding (state this in the artifact):\n${missing.map((m) => `- ${m}`).join("\n")}` : "",
    provisional ? "Grounding is incomplete: keep the proposal provisional and ask for the missing input." : "",
  ].filter(Boolean).join("\n");
  return { images: payloads, note };
}

/* ------------------------------------------------------------------ */
/* Artifact integration                                                */
/* ------------------------------------------------------------------ */

export interface GroundingArtifactContext {
  stage: DesignStage;
  intent: DesignIntent;
  title: string;
  context: DesignContext;
  chosenDirectionName?: string | null;
}

function reuseUniverse(grounding: DesignGrounding, context: DesignContext): Set<string> {
  const values = [
    ...grounding.components.flatMap((component) => [
      component.name,
      component.path,
      path.basename(component.path),
    ]),
    ...grounding.tokens.flatMap((token) => [token.name, token.name.replace(/^--/, "")]),
    ...grounding.conventions.map((convention) => convention.name),
    ...context.components,
    ...context.patterns,
  ];
  return new Set(values.map((value) => normalizeName(value)).filter(Boolean));
}

function collectImpacts(artifact: DesignArtifact): DesignProposalImpact[] {
  const impacts: DesignProposalImpact[] = [];
  if (artifact.impact) impacts.push(artifact.impact);
  for (const direction of artifact.directions ?? []) if (direction.impact) impacts.push(direction.impact);
  for (const option of artifact.options ?? []) if (option.impact) impacts.push(option.impact);
  return impacts;
}

function validateImpacts(
  artifact: DesignArtifact,
  grounding: DesignGrounding,
  context: DesignContext,
): void {
  const universe = reuseUniverse(grounding, context);
  const proposals = [
    ...(artifact.directions ?? []).map((direction) => ({ name: direction.name, impact: direction.impact })),
    ...(artifact.options ?? []).map((option) => ({ name: option.name, impact: option.impact })),
  ];
  if (artifact.kind === "directions") {
    for (const proposal of proposals) {
      if (!proposal.impact) {
        throw new Error(
          `The direction "${proposal.name}" does not declare impact.reuse/change/add, so a reviewer cannot tell what it reuses from the current product. Add the impact and, when it adds a pattern, newPatternJustification.`,
        );
      }
    }
  }
  if (artifact.kind === "spec" && !artifact.impact) {
    throw new Error(
      "The spec does not declare impact.reuse/change/add. Add the impact and, when it adds a pattern, newPatternJustification.",
    );
  }
  for (const impact of collectImpacts(artifact)) {
    const unresolved = impact.reuse.filter((name) => !universe.has(normalizeName(name)));
    if (unresolved.length > 0) {
      throw new Error(
        `The proposal claims to reuse ${unresolved.map((name) => `"${name}"`).join(", ")}, but ${
          grounding.provenance ? `that is not in the current product at ${grounding.provenance.shortCommit}` : "no current-product grounding was captured"
        }. Remove the claim or ground it first.`,
      );
    }
    if (impact.add.length > 0 && !impact.newPatternJustification?.trim()) {
      throw new Error(
        `The proposal adds ${impact.add.map((name) => `"${name}"`).join(", ")} without saying why the existing patterns are insufficient. Add impact.newPatternJustification.`,
      );
    }
  }
}

function defaultReuse(grounding: DesignGrounding, context: DesignContext): string[] {
  return unique([
    ...context.patterns,
    ...grounding.components.slice(0, 8).map((component) => component.name),
    ...grounding.tokens.slice(0, 6).map((token) => token.name),
  ]);
}

function defaultChange(context: DesignContext): string[] {
  if (context.screens.length > 0) return unique(context.screens);
  return context.route ? [context.route] : [];
}

function deriveCurrentState(
  artifact: DesignArtifact,
  grounding: DesignGrounding,
  ctx: GroundingArtifactContext,
): DesignCurrentState {
  const impacts = collectImpacts(artifact);
  const reuse = unique(impacts.flatMap((impact) => impact.reuse));
  const change = unique(impacts.flatMap((impact) => impact.change));
  const add = unique(impacts.flatMap((impact) => impact.add));
  const justifications = unique(
    impacts
      .map((impact) => impact.newPatternJustification?.trim() ?? "")
      .filter(Boolean),
  );

  const newPatterns = add.map((name, index) => ({
    name,
    whyExistingInsufficient:
      justifications[index] ??
      justifications[0] ??
      (grounding.provisional
        ? "Grounding is provisional, so this addition is not yet justified against the current product. Capture the missing evidence before G2."
        : `No existing component, token or convention covers "${name}", so it is added.`),
  }));

  const screenshots = grounding.screens.filter((screen) => screen.captured);
  const missing = grounding.missing;
  const provisional = grounding.provisional || missing.length > 0;
  return {
    provenance: grounding.provenance,
    screenshots,
    reuse: reuse.length > 0 ? reuse : defaultReuse(grounding, ctx.context),
    change: change.length > 0 ? change : defaultChange(ctx.context),
    add,
    newPatterns,
    missing,
    provisional,
    summary: summarizeGrounding(grounding),
  };
}

function currentStateMarkdown(state: DesignCurrentState): string {
  const provenance = state.provenance;
  const lines: string[] = [
    "## Current state (grounding)",
    "",
    provenance
      ? `_Captured from **${provenance.repository.name}** at **${provenance.shortCommit}** (\`${provenance.ref}\`) on ${provenance.capturedAt}${provenance.runtimeUrl ? ` from ${provenance.runtimeUrl}` : ""}._`
      : "_No current-product commit could be named for this pass._",
    "",
  ];
  if (state.provisional) {
    lines.push(
      "**Provisional.** Some current-state evidence is missing, so this artifact does not present invented UI as grounded.",
      "",
    );
  }
  lines.push("### Screenshots", "");
  if (state.screenshots.length > 0) {
    for (const screen of state.screenshots) {
      lines.push(`- [${screen.name} (${screen.route})](${screen.url}) — ${screen.alt}`);
    }
  } else {
    lines.push("- No screenshots were captured.");
  }
  lines.push("", "### Reuse / change / add", "");
  lines.push(`- **Reuse:** ${state.reuse.length ? state.reuse.join(", ") : "none captured"}`);
  lines.push(`- **Change:** ${state.change.length ? state.change.join(", ") : "none named"}`);
  lines.push(`- **Add:** ${state.add.length ? state.add.join(", ") : "nothing new claimed"}`);
  if (state.newPatterns.length > 0) {
    lines.push("", "### Why an existing pattern is insufficient", "");
    for (const pattern of state.newPatterns) {
      lines.push(`- **${pattern.name}:** ${pattern.whyExistingInsufficient}`);
    }
  }
  if (state.missing.length > 0) {
    lines.push("", "### Missing current-product evidence", "");
    for (const missing of state.missing) {
      lines.push(`- **${missing.kind}:** ${missing.detail}`);
    }
  }
  lines.push("");
  return lines.join("\n");
}

/**
 * Attach the authoritative grounding pack and current-state section to an
 * artifact, and reject claims that the current product cannot support.
 *
 * The harness may describe impact, but it cannot supply screenshots or a
 * provenance commit: those always come from the stored pack.
 */
export function attachGroundingToArtifact(
  artifact: DesignArtifact,
  grounding: DesignGrounding,
  ctx: GroundingArtifactContext,
  options: { prependBody?: boolean } = {},
): DesignArtifact {
  validateImpacts(artifact, grounding, ctx.context);

  if (artifact.currentState?.provenance && grounding.provenance) {
    if (artifact.currentState.provenance.commit !== grounding.provenance.commit) {
      throw new Error(
        `The artifact cites commit ${artifact.currentState.provenance.commit.slice(0, 7)}, but the grounding pack was captured at ${grounding.provenance.shortCommit}. Use the attached current-state evidence.`,
      );
    }
  }

  const currentState = deriveCurrentState(artifact, grounding, ctx);
  const next: DesignArtifact = {
    ...artifact,
    grounding,
    currentState,
    meta: {
      ...(artifact.meta ?? {}),
      grounding: {
        status: grounding.status,
        provisional: grounding.provisional,
        commit: grounding.provenance?.commit ?? null,
        shortCommit: grounding.provenance?.shortCommit ?? null,
        screens: grounding.screens.filter((screen) => screen.captured).length,
        missing: grounding.missing.length,
      },
    },
  };

  // Built-in artifacts get the section in the document itself so a pinned spec
  // stays readable outside the studio. A harness body is preserved verbatim:
  // its structured `currentState` is rendered beside it, not injected into it.
  if (options.prependBody && artifact.format === "markdown" && !artifact.body.includes("## Current state (grounding)")) {
    next.body = `${currentStateMarkdown(currentState)}\n${artifact.body}`;
  }
  return next;
}

/* ------------------------------------------------------------------ */
/* Headless Chrome capture                                             */
/* ------------------------------------------------------------------ */

const CHROME_CANDIDATES = [
  process.env.AUTOPILOT_CHROME_PATH,
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  "/Applications/Chromium.app/Contents/MacOS/Chromium",
  "/usr/bin/google-chrome",
  "/usr/bin/google-chrome-stable",
  "/usr/bin/chromium",
  "/usr/bin/chromium-browser",
].filter((value): value is string => Boolean(value));

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

/**
 * Screenshot a URL with the same headless Chrome CDP path as `pnpm shot`.
 *
 * It is deliberately a single short-lived process per capture: a design pass
 * must not leave a browser or debugging port behind when capture fails.
 */
export function createChromeScreenshotCapture(): DesignGroundingScreenCapture | null {
  const chrome = CHROME_CANDIDATES.find((candidate) => existsSync(candidate));
  if (!chrome) return null;

  return {
    describe: () => `Headless Chrome (${chrome})`,
    async capture(input) {
      const port = 9400 + Math.floor(Math.random() * 400);
      const profile = await mkdtemp(path.join(os.tmpdir(), "autopilot-chrome-"));
      const child = spawn(
        chrome,
        [
          "--headless=new",
          "--no-sandbox",
          "--disable-gpu",
          "--disable-crash-reporter",
          "--disable-dev-shm-usage",
          "--hide-scrollbars",
          "--no-first-run",
          "--no-default-browser-check",
          "--use-mock-keychain",
          "--password-store=basic",
          "--disable-sync",
          "--disable-background-networking",
          `--remote-debugging-port=${port}`,
          `--user-data-dir=${profile}`,
          `--window-size=${input.width ?? SCREEN_WIDTH},${input.height ?? SCREEN_HEIGHT}`,
          "about:blank",
        ],
        {
          env: { ...process.env, HOME: os.tmpdir() },
          stdio: ["ignore", "ignore", "ignore"],
        },
      );

      let socket: WebSocket | null = null;
      try {
        let ready = false;
        for (let attempt = 0; attempt < 80; attempt++) {
          try {
            const response = await fetch(`http://127.0.0.1:${port}/json/version`);
            if (response.ok) {
              ready = true;
              break;
            }
          } catch {
            /* still starting */
          }
          await sleep(250);
        }
        if (!ready) throw new Error("headless Chrome did not expose its debugging port");

        const target = (await fetch(
          `http://127.0.0.1:${port}/json/new?${encodeURIComponent(input.url)}`,
          { method: "PUT" },
        ).then((response) => response.json())) as { webSocketDebuggerUrl?: string };
        if (!target.webSocketDebuggerUrl) throw new Error("headless Chrome did not create a page target");

        socket = new WebSocket(target.webSocketDebuggerUrl, { maxPayload: 256 * 1024 * 1024 });
        let messageId = 0;
        const pending = new Map<number, (value: any) => void>();
        socket.on("message", (raw) => {
          const message = JSON.parse(String(raw)) as { id?: number; result?: any };
          if (!message.id || !pending.has(message.id)) return;
          pending.get(message.id)!(message.result);
          pending.delete(message.id);
        });
        await new Promise<void>((resolve, reject) => {
          socket!.once("open", resolve);
          socket!.once("error", reject);
        });
        const send = (method: string, params: Record<string, unknown> = {}) =>
          new Promise<any>((resolve) => {
            const id = ++messageId;
            pending.set(id, resolve);
            socket!.send(JSON.stringify({ id, method, params }));
          });

        await send("Page.enable");
        await send("Emulation.setDeviceMetricsOverride", {
          width: input.width ?? SCREEN_WIDTH,
          height: input.height ?? SCREEN_HEIGHT,
          deviceScaleFactor: 2,
          mobile: false,
        });
        await send("Page.navigate", { url: input.url });
        await sleep(1800);
        for (const click of input.clicks ?? []) {
          await send("Runtime.evaluate", {
            expression: `(() => {
              const target = [...document.querySelectorAll("button, [role=tab], [role=button]")]
                .find((node) => (node.textContent || "").includes(${JSON.stringify(click)}));
              if (target) target.click();
              return target ? "clicked" : "not-found";
            })()`,
            returnByValue: true,
          });
          await sleep(700);
        }
        const screenshot = await send("Page.captureScreenshot", {
          format: "png",
          captureBeyondViewport: false,
        });
        if (!screenshot?.data) throw new Error("headless Chrome returned no screenshot data");
        await writeFile(input.outFile, Buffer.from(screenshot.data, "base64"));
      } finally {
        socket?.close();
        child.kill("SIGKILL");
        await sleep(150);
        await rm(profile, { recursive: true, force: true }).catch(() => undefined);
      }
    },
  };
}


/**
 * Screenshot any product by running an operator-configured command.
 *
 * The project's playbook (`capture`) names a command that writes one PNG:
 * `{out}` is replaced by the file to write and `{route}` by the screen's route
 * or name (`{url}` by the product URL when one is set). It is how a native
 * app is grounded, for example `pnpm native -- --capture {out} --capture-delay-ms 4000 --exit-after-capture --screen {route}`.
 * The command is split into arguments and run without a shell.
 */
export function createCommandScreenshotCapture(commandLine: string, cwd?: string): DesignGroundingScreenCapture | null {
  const argv = splitCommandLine(commandLine.trim());
  if (argv.length === 0) return null;
  return {
    needsUrl: false,
    describe: () => `Command (${argv[0]})`,
    async capture(input) {
      const [bin, ...args] = fillCommandPlaceholders(argv, { out: input.outFile, route: input.url, url: input.url });
      await new Promise<void>((resolve, reject) => {
        const child = spawn(bin!, args, { cwd, stdio: ["ignore", "ignore", "pipe"] });
        let stderr = "";
        child.stderr.on("data", (chunk) => (stderr = (stderr + String(chunk)).slice(-500)));
        const timer = setTimeout(() => child.kill("SIGKILL"), input.timeoutMs ?? 120_000);
        child.once("error", reject);
        child.once("close", (code) => {
          clearTimeout(timer);
          if (code === 0) resolve();
          else reject(new Error(`the capture command exited with ${code}${stderr ? `: ${stderr.trim()}` : ""}`));
        });
      });
    },
  };
}

/** A first build of a native app can take minutes before its frame is captured. */
const RUNTIME_CAPTURE_TIMEOUT_MS = 10 * 60_000;

/**
 * Screenshot the product by running the playbook's capture command on a
 * connected computer: in a workstream's checkout that computer holds, or in
 * the repository's checkout recorded there (`path`). The control plane never
 * opens that path; the runtime runs the command there and sends the PNG back.
 */
export function createRuntimeScreenshotCapture(
  runtimes: Required<Pick<CaptureRuntimes, "execInWorkspace">>,
  target: { runtimeId: string; runtimeName: string; workstreamId: string; path?: string },
  command: string,
): DesignGroundingScreenCapture {
  return {
    needsUrl: false,
    describe: () => `Command on ${target.runtimeName}`,
    async capture(input) {
      await runCaptureOnRuntime(runtimes, { ...target, where: target.path ?? "this work's checkout" }, command, input);
    },
  };
}

/** The capture command on one computer; its PNG written to `outFile`, or its failure thrown with the computer's reason. */
async function runCaptureOnRuntime(
  runtimes: Required<Pick<CaptureRuntimes, "execInWorkspace">>,
  target: { runtimeId: string; runtimeName: string; workstreamId: string; where: string; path?: string; checkout?: WorkspaceCheckout },
  command: string,
  input: { url?: string; outFile: string; timeoutMs?: number },
): Promise<void> {
  const result = await runtimes.execInWorkspace({
    runtimeId: target.runtimeId,
    workstreamId: target.workstreamId,
    action: "capture",
    command,
    ...(target.path ? { workspace: target.path, workspaceOnRuntime: true } : {}),
    ...(target.checkout ? { checkout: target.checkout } : {}),
    ...(input.url ? { route: input.url } : {}),
    timeoutMs: input.timeoutMs ?? RUNTIME_CAPTURE_TIMEOUT_MS,
  });
  if (!result.ok || !result.screenshot?.data) {
    const output = String(result.output ?? "").trim().split("\n").filter(Boolean).slice(-3).join(" ");
    const why = [result.ok ? "The capture command wrote no screenshot." : result.detail, output].filter(Boolean).join(" ");
    throw new Error(`The screenshot command failed on ${target.runtimeName} in ${target.where}: ${why}`);
  }
  await writeFile(input.outFile, Buffer.from(result.screenshot.data, "base64"));
}

/** The checkout a project-level capture prepares: one per repository, kept between captures so builds stay warm. */
export function baseCaptureWorkspaceId(repoId: string): string {
  return `capture_${repoId}`;
}

/**
 * Screenshot the product in a checkout of the repository's base branch that
 * an online computer prepares for the request, at the tip the forge reports
 * now. For a caller with no workstream and no checkout recorded anywhere.
 */
export function createBaseCheckoutScreenshotCapture(
  runtimes: Required<Pick<CaptureRuntimes, "execInWorkspace" | "verifyRuntimes" | "checkoutLeases">>,
  repo: { id: string; remoteUrl: string; baseBranch: string },
  command: string,
): DesignGroundingScreenCapture {
  return {
    needsUrl: false,
    describe: () => `Command in a prepared checkout of ${repo.baseBranch}`,
    async capture(input) {
      const provisioner = checkoutProvisioner({ leases: runtimes.checkoutLeases, sealForgeAccess: sealedForgeAccess });
      if ("error" in provisioner) throw new Error(provisioner.error);
      const tip = await forgeBranchTip(repo.remoteUrl, repo.baseBranch).catch((err: unknown) => {
        throw new Error(`Could not read ${repo.baseBranch} on ${repo.remoteUrl}: ${err instanceof Error ? err.message : String(err)}`);
      });
      if (!tip) throw new Error(`${repo.remoteUrl} has no ${repo.baseBranch} branch yet, so there is no product to screenshot.`);
      const workstreamId = baseCaptureWorkspaceId(repo.id);
      const online = (await runtimes.verifyRuntimes()).map((runtime) => ({
        transport: "git" as const,
        forgeWorkspace: false,
        checkoutOnDemand: false,
        publicKey: null,
        ...runtime,
      }));
      const plan = await provisioner.plan(
        {
          workstreamId,
          branch: repo.baseBranch,
          baseBranch: repo.baseBranch,
          mode: "forge",
          repo: { id: repo.id, remoteUrl: repo.remoteUrl },
          recordedHead: tip,
          mirrorBaseRef: null,
          lastRuntimeId: null,
          unpushed: null,
          names: {},
          sharedPath: "",
        },
        online,
        WORKSPACE_EXEC_TIMEOUT_MS,
      );
      if (!plan.ok) throw new Error(`The screenshot command could not run: ${plan.detail}`);
      try {
        await runCaptureOnRuntime(
          runtimes,
          {
            runtimeId: plan.runtimeId,
            runtimeName: plan.runtimeName,
            workstreamId,
            where: `a checkout of ${repo.baseBranch} it prepared at ${tip.slice(0, 7)}`,
            ...(plan.checkout ? { checkout: plan.checkout } : {}),
          },
          command,
          input,
        );
      } finally {
        await plan.release();
      }
    },
  };
}

/**
 * The project's own way to screenshot its product. How to screenshot is the
 * project's knowledge (its playbook's `capture` command), not a global
 * setting, and the command runs in a checkout of the repository: the one the
 * control plane can see itself (`source_path`), else the calling workstream's
 * own checkout on the online computer that ran it last, else one the app
 * recorded on a computer whose runtime is online. Null when the playbook
 * names no command; `missing` says why one cannot run.
 */
export async function playbookScreenCapture(
  db: Db,
  projectId: string,
  repo?: { id?: unknown; source_path?: unknown } | null,
  runtimes?: CaptureRuntimes | null,
  workstreamId?: string | null,
): Promise<{ capture: DesignGroundingScreenCapture | null; missing: string | null } | null> {
  const playbook = projectPlaybook((await db.one<Row>(`select configuration from projects where id = $1`, [projectId]))?.configuration);
  const command = playbook.capture;
  if (!command) return null;
  const checkout =
    repo ??
    (await db.one<Row>(`select id, source_path from repos where project_id = $1 order by sort_order asc, created_at asc limit 1`, [projectId]));
  const remote = checkout?.id
    ? await db.one<Row>(`select remote_url, default_branch from repos where id = $1`, [String(checkout.id)])
    : null;
  const sourcePath = typeof checkout?.source_path === "string" && checkout.source_path ? checkout.source_path : null;
  if (sourcePath && existsSync(sourcePath)) {
    return { capture: createCommandScreenshotCapture(command, sourcePath), missing: null };
  }
  const missing = (detail: string) => ({ capture: null, missing: `The project's playbook names a screenshot command, but ${detail}` });
  const able = runtimes?.execInWorkspace ? (runtimes as Required<Pick<CaptureRuntimes, "execInWorkspace">>) : null;
  const online = able ? ((await runtimes!.verifyRuntimes?.()) ?? []) : [];
  if (able && workstreamId) {
    // A computer that keeps its own checkouts holds this work's at its home.
    const last = await db.one<Row>(
      `select runtime_id from runs where workstream_id = $1 and runtime_id is not null order by created_at desc limit 1`,
      [workstreamId],
    );
    const holder = online.find((runtime) => runtime.runtimeId === String(last?.runtime_id) && runtime.transport !== "shared");
    if (holder) {
      return {
        capture: createRuntimeScreenshotCapture(able, { runtimeId: holder.runtimeId, runtimeName: holder.name, workstreamId }, command),
        missing: null,
      };
    }
  }
  const recorded = checkout?.id
    ? await db.rows<Row>(
        `select s.path, rt.id as runtime_id, rt.name as runtime_name from repo_local_sources s
           join runtimes rt on rt.machine_id = s.machine_id
          where s.repo_id = $1`,
        [String(checkout.id)],
      )
    : [];
  // No checkout anywhere that can run it: an online computer prepares one of the base branch.
  const prepared = (): { capture: DesignGroundingScreenCapture; missing: null } | null => {
    const remoteUrl = typeof remote?.remote_url === "string" ? remote.remote_url.trim() : "";
    if (!able || !remoteUrl || !runtimes?.verifyRuntimes || !runtimes.checkoutLeases) return null;
    if (!online.some((runtime) => runtime.transport === "git" && runtime.forgeWorkspace && runtime.checkoutOnDemand)) return null;
    const baseBranch = typeof remote?.default_branch === "string" && remote.default_branch ? remote.default_branch : "main";
    return {
      capture: createBaseCheckoutScreenshotCapture(
        runtimes as Required<Pick<CaptureRuntimes, "execInWorkspace" | "verifyRuntimes" | "checkoutLeases">>,
        { id: String(checkout!.id), remoteUrl, baseBranch },
        command,
      ),
      missing: null,
    };
  };
  if (recorded.length === 0) {
    const fallback = prepared();
    if (fallback) return fallback;
    return missing(
      workstreamId
        ? "the computer that holds this work's checkout is not online, and no checkout of the repository is recorded on a computer that runs Autopilot. Start this work's runtime again, or choose the repository's folder in the project's settings on a computer with a runtime."
        : "no checkout of the repository is recorded on a computer that runs Autopilot, so there is nowhere to run it. Ask from a workstream, whose checkout is used, or choose the repository's folder in the project's settings on a computer with a runtime.",
    );
  }
  // The hub's order: the local runtime first.
  for (const runtime of online) {
    const source = recorded.find((row) => String(row.runtime_id) === runtime.runtimeId);
    if (!source) continue;
    return {
      capture: createRuntimeScreenshotCapture(
        able!,
        // No workstream owns a recorded checkout; the project names the request.
        { runtimeId: runtime.runtimeId, runtimeName: runtime.name, path: String(source.path), workstreamId: projectId },
        command,
      ),
      missing: null,
    };
  }
  const fallback = prepared();
  if (fallback) return fallback;
  const names = [...new Set(recorded.map((row) => String(row.runtime_name || row.runtime_id)))].join(", ");
  return missing(`the computers with a checkout of the repository (${names}) are not online, so it cannot run. Start Autopilot on one of them and try again.`);
}

/** The environment's fallback backend for a web product with no playbook: headless Chrome. */
export function createConfiguredScreenCapture(): DesignGroundingScreenCapture | null {
  return createChromeScreenshotCapture();
}
