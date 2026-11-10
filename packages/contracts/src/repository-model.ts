/**
 * A maintained, advisory map of one repository.
 *
 * The model is a projection of a merged commit, never a second source of
 * truth. It records where things live and how the repository is put together
 * so an agent can start in the right place; it deliberately does not store
 * source bodies, secrets or files the repository excludes from git.
 */
export type RepositoryModelState = "current" | "stale" | "missing" | "unknown";

export type RepositoryModuleKind =
  | "app"
  | "package"
  | "worker"
  | "service"
  | "library"
  | "tool"
  | "workspace"
  | "other";

/** One directory in the repository's top-level shape. */
export interface RepositoryRootDirectory {
  path: string;
  /** Tracked files below this directory (after sensitive/binary exclusions). */
  files: number;
  /** A short inference from the directory's name, or null when unknown. */
  purpose: string | null;
}

/** One package, application, worker or library discovered from its manifest. */
export interface RepositoryModule {
  path: string;
  name: string;
  kind: RepositoryModuleKind;
  /** Manifest that defined the module, relative to the repository root. */
  manifest: string | null;
  /** Entry files that are known to exist at the modelled commit. */
  entryPoints: string[];
  /** Directories that hold colocated or dedicated tests. */
  testPaths: string[];
}

export interface RepositoryEntryPoint {
  path: string;
  kind: "app" | "server" | "cli" | "worker" | "library" | "test" | "script";
  /** Why this path is an entry point (a script, manifest field or convention). */
  description: string;
  /** Module directory this entry belongs to, or null for a repository root file. */
  modulePath: string | null;
}

export interface RepositoryKeyFile {
  path: string;
  kind:
    | "manifest"
    | "workspace"
    | "lockfile"
    | "config"
    | "docs"
    | "ci"
    | "container"
    | "schema"
    | "instruction";
  /** Why an agent should open it first. */
  reason: string;
}

export interface RepositoryConventions {
  packageManager: string | null;
  /** Most common tracked file extensions, highest first. */
  languages: Array<{ extension: string; files: number }>;
  testCommand: string | null;
  typecheckCommand: string | null;
  lintCommand: string | null;
  buildCommand: string | null;
  devCommand: string | null;
  testFramework: string | null;
  moduleSystem: string | null;
  formatting: string | null;
  /** Short, factual conventions derived from the tree and manifests. */
  notes: string[];
}

export interface RepositoryModel {
  repoId: string;
  repoName: string;
  defaultBranch: string;
  /** The merged commit this model describes. */
  commit: string;
  shortCommit: string;
  refreshedAt: string;
  refreshedBy: string;
  /** Tracked files analysed after sensitive/binary exclusions. */
  fileCount: number;
  layout: {
    rootDirectories: RepositoryRootDirectory[];
    topLevelFiles: string[];
    modules: RepositoryModule[];
    /** True when a cap trimmed a list; the model is still usable but partial. */
    truncated: boolean;
  };
  entryPoints: RepositoryEntryPoint[];
  keyFiles: RepositoryKeyFile[];
  conventions: RepositoryConventions;
  /**
   * Counts only. Excluded paths are never named, because a file name can leak
   * intent (for example `.env.production` or an SSH key).
   */
  excluded: {
    sensitive: number;
    binary: number;
    generated: number;
  };
  warnings: string[];
}

/** Current relationship between a stored model and the base branch. */
export interface RepositoryModelStatus {
  repoId: string;
  state: RepositoryModelState;
  /** Commit the stored model describes, or null when none exists. */
  commit: string | null;
  shortCommit: string | null;
  defaultBranch: string;
  refreshedAt: string | null;
  /** Base branch commit right now, or null when it cannot be read. */
  currentCommit: string | null;
  /** Merged commits since the model's commit, when it is an ancestor. */
  behind: number | null;
  /** Why the model is stale or unknown; null when it is current. */
  staleReason: string | null;
  lastError: string | null;
  lastMismatchAt: string | null;
  /** The most recent worker report, kept so a reader can see what disagreed. */
  lastMismatch: RepositoryModelMismatchReport | null;
  mismatchCount: number;
  moduleCount: number;
  entryPointCount: number;
}

/**
 * The worker-facing reference. The model itself lives in a read-only file
 * materialised into the run's worktree; this is the pointer plus freshness.
 */
export interface RepositoryModelReference {
  repoId: string;
  commit: string;
  shortCommit: string;
  defaultBranch: string;
  refreshedAt: string;
  /** Absolute path inside the run's worktree. */
  path: string;
  stale: boolean;
  staleReason: string | null;
  mismatchCount: number;
}

export interface RepositoryModelMismatchReport {
  detail: string;
  paths: string[];
  /** Optional worker classification, e.g. "missing-file" or "wrong-location". */
  kind: string | null;
  reportedAt: string;
  reportedBy: string;
  workstreamId: string | null;
  runId: string | null;
}

/**
 * Tell the worker which map exists and how to challenge it.
 *
 * The map is deliberately advisory: a path that moved is reported, not worked
 * around, and the merged commit remains the authority.
 */
export function repositoryModelSection(
  model: RepositoryModelReference | null | undefined,
): string {
  if (!model) return "";
  const safe = (value: unknown) =>
    String(value ?? "")
      .replace(/[\r\n]+/g, " ")
      .replace(/`/g, "'")
      .slice(0, 400);
  return [
    "## Repository model (advisory)",
    "",
    "A maintained map of this repository was produced from a merged commit. Read it before exploring so you can go straight to the relevant area:",
    "",
    `- Model file: \`${safe(model.path)}\``,
    `- Describes commit: \`${safe(model.shortCommit)}\` on \`${safe(model.defaultBranch)}\``,
    `- Last refreshed: ${safe(model.refreshedAt)}`,
    ...(model.stale
      ? [
          `- **Stale:** ${safe(model.staleReason ?? "the base branch has moved since this model was refreshed")}. Treat the map as a hint and verify every path in the code.`,
        ]
      : []),
    "",
    "The model is a map, not a copy, and the code always wins. If a path, entry point or convention in it disagrees with the tree, report it instead of silently working around it:",
    "",
    '    autopilot repo mismatch --detail "what disagreed" --path "the/path"',
    "",
    "That records the mismatch on the workstream and refreshes the model from the merged base branch. Continue from the code after reporting it.",
  ].join("\n");
}
