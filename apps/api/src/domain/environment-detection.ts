import type {
  EnvironmentConfidence,
  EnvironmentKind,
  EnvironmentReleaseFlow,
} from "@autopilot/contracts";
import {
  HOSTING_CONFIG_FILES,
  type DeploymentSignals,
  type RepoWorkflowFile,
} from "./providers/deployments";

/**
 * Finding a repository's environments and release flow from what CI and the
 * forge already record. Pure: signals in, findings out. Each finding names its
 * evidence and a confidence, and a signal that is absent is never guessed.
 */

export interface DetectedEnvironment {
  name: string;
  kind: EnvironmentKind;
  url: string | null;
  flow: EnvironmentReleaseFlow;
  confidence: EnvironmentConfidence;
  source: string;
  evidence: string[];
}

interface Candidate {
  kind: EnvironmentKind;
  /** Higher wins as the primary reading of the environment. */
  priority: number;
  source: string;
  evidence: string;
  flow: EnvironmentReleaseFlow;
  url?: string | null;
}

const PRODUCTION_NAME = /^(prod(uction)?|live|release)$/i;
const STAGING_NAME = /^(stag(e|ing)|pre-?prod(uction)?|qa|uat|test(ing)?)$/i;
const PREVIEW_NAME = /^(preview|review|pr-?\d*|dev(elopment)?)([\s/_-].*)?$/i;
const SEMVER_TAG = /^v?\d+\.\d+(\.\d+)?([-+].*)?$/;
const DEFAULT_BRANCHES = ["main", "master"];
const DEPLOY_WORDS = /deploy|release|publish|ship|production|\bprod\b|rollout/i;
const DEPLOY_STEPS =
  /vercel|flyctl|fly\s+deploy|firebase|netlify|wrangler|aws-actions|azure\/(webapps|functions)|google-github-actions\/(deploy|release)|kubectl|helm\s|docker\/build-push-action|serverless\s+deploy|railway|heroku|appleboy\/ssh|rsync|cap\s+production/i;

/** The environment kind a forge environment name stands for, or null for an unrecognised one. */
export function environmentKindForName(name: string): EnvironmentKind | null {
  const trimmed = name.trim();
  if (PRODUCTION_NAME.test(trimmed)) return "production";
  if (STAGING_NAME.test(trimmed)) return "staging";
  if (PREVIEW_NAME.test(trimmed)) return "preview";
  // "Production – web", "prod-eu": a production word anywhere as its own token.
  if (/(^|[^a-z])(prod(uction)?|live)([^a-z]|$)/i.test(trimmed)) return "production";
  if (/(^|[^a-z])(stag(e|ing)|uat)([^a-z]|$)/i.test(trimmed)) return "staging";
  return null;
}

export interface WorkflowReading {
  path: string;
  /** The workflow's display name, else its file name. */
  name: string;
  deploys: boolean;
  /** Environments named by `environment:` on a job. */
  environments: string[];
  pushBranches: string[];
  pushTags: string[];
  onRelease: boolean;
  manual: boolean;
}

function unquote(value: string): string {
  return value.trim().replace(/\s+#.*$/, "").replace(/^['"]|['"]$/g, "").trim();
}

/** List items under a YAML key, in either flow (`[a, b]`) or block (`- a`) form. */
function listUnder(lines: string[], from: number): string[] {
  const head = lines[from] ?? "";
  const inline = /\[(.*)\]/.exec(head);
  if (inline) return (inline[1] ?? "").split(",").map(unquote).filter(Boolean);
  const indent = head.search(/\S/);
  const items: string[] = [];
  for (let ix = from + 1; ix < lines.length; ix += 1) {
    const line = lines[ix] ?? "";
    if (!line.trim() || line.trim().startsWith("#")) continue;
    if (line.search(/\S/) < indent) break;
    const item = /^\s*-\s*(.+)$/.exec(line);
    if (!item) break;
    items.push(unquote(item[1] ?? ""));
  }
  return items.filter(Boolean);
}

/** What a GitHub Actions workflow file says about how and when it deploys. Line-based on purpose: no YAML dependency. */
export function readWorkflow(file: RepoWorkflowFile): WorkflowReading {
  const lines = file.content.split(/\r?\n/);
  const base = file.path.split("/").pop() ?? file.path;
  const name = unquote(/^name:\s*(.+)$/m.exec(file.content)?.[1] ?? "") || base;
  const environments = new Set<string>();
  const pushBranches: string[] = [];
  const pushTags: string[] = [];
  let onRelease = false;
  let manual = false;
  let inPush = false;
  let pushIndent = 0;
  lines.forEach((line, ix) => {
    const indent = line.search(/\S/);
    if (indent < 0 || line.trim().startsWith("#")) return;
    if (/^\s*push\s*:/.test(line)) {
      inPush = true;
      pushIndent = indent;
      const inline = /\{(.*)\}/.exec(line);
      if (inline) {
        const branches = /branches\s*:\s*\[([^\]]*)\]/.exec(inline[1] ?? "");
        if (branches) pushBranches.push(...(branches[1] ?? "").split(",").map(unquote).filter(Boolean));
      }
      return;
    }
    if (inPush && indent <= pushIndent) inPush = false;
    if (inPush) {
      if (/^\s*branches\s*:/.test(line)) pushBranches.push(...listUnder(lines, ix));
      if (/^\s*tags\s*:/.test(line)) pushTags.push(...listUnder(lines, ix));
    }
    if (/^\s*release\s*:/.test(line)) onRelease = true;
    if (/^\s*workflow_dispatch\s*:?/.test(line)) manual = true;
    const env = /^\s*environment\s*:\s*(.*)$/.exec(line);
    if (env) {
      const value = unquote(env[1] ?? "");
      if (value && !value.startsWith("${{") && !value.startsWith("{")) environments.add(value);
      if (!value) {
        const nested = /^\s*name\s*:\s*(.+)$/.exec(lines[ix + 1] ?? "");
        const nestedName = unquote(nested?.[1] ?? "");
        if (nestedName && !nestedName.startsWith("${{")) environments.add(nestedName);
      }
    }
    const inlineName = /^\s*environment\s*:\s*\{[^}]*name\s*:\s*([^,}]+)/.exec(line);
    if (inlineName) environments.add(unquote(inlineName[1] ?? ""));
  });
  const deploys =
    DEPLOY_WORDS.test(base) || DEPLOY_WORDS.test(name) || environments.size > 0 || DEPLOY_STEPS.test(file.content);
  return {
    path: file.path,
    name,
    deploys,
    environments: [...environments],
    pushBranches,
    pushTags,
    onRelease,
    manual,
  };
}

function flow(partial: Partial<EnvironmentReleaseFlow> & Pick<EnvironmentReleaseFlow, "readFrom">): EnvironmentReleaseFlow {
  return { branch: null, tag: null, workflow: null, deployment: null, ...partial };
}

const RANK: Record<EnvironmentConfidence, number> = { low: 0, medium: 1, high: 2 };
const BY_RANK: EnvironmentConfidence[] = ["low", "medium", "high"];

function plural(count: number, noun: string): string {
  return `${count} ${noun}${count === 1 ? "" : "s"}`;
}

/**
 * The production, staging and preview environments a repository's signals
 * support, most reliable reading first. At most one finding per kind: the
 * strongest signal is the primary and the others are kept as its evidence.
 */
export function detectEnvironments(signals: DeploymentSignals): DetectedEnvironment[] {
  const candidates: Candidate[] = [];
  const workflows = signals.workflows.map(readWorkflow).filter((reading) => reading.deploys);
  const defaultBranch = signals.defaultBranch || "main";
  const workflowFor = (environment: string) =>
    workflows.find((reading) => reading.environments.some((name) => name.toLowerCase() === environment.toLowerCase()));

  // 1. The forge's own deployment environments and records.
  const named = new Set<string>(signals.environments);
  for (const deployment of signals.deployments) named.add(deployment.environment);
  for (const environment of named) {
    const kind = environmentKindForName(environment);
    if (!kind) continue;
    const records = signals.deployments.filter((deployment) => deployment.environment === environment);
    const latest = records[0];
    const workflow = workflowFor(environment);
    candidates.push({
      kind,
      priority: records.length > 0 ? 100 : 60,
      source: "GitHub deployments",
      evidence:
        records.length > 0
          ? `GitHub environment “${environment}” has ${plural(records.length, "deployment")}, the latest on ${latest?.createdAt.slice(0, 10)}.`
          : `GitHub environment “${environment}” is defined but has no deployments yet.`,
      flow: flow({
        readFrom: "deployment",
        deployment: environment,
        workflow: workflow?.path.split("/").pop() ?? null,
        branch: workflow?.pushBranches[0] ?? (kind === "production" ? defaultBranch : null),
      }),
      url: latest?.url ?? null,
    });
  }

  // 2. Deployment workflows: their triggers say what marks a release.
  for (const reading of workflows) {
    const file = reading.path.split("/").pop() ?? reading.path;
    for (const environment of reading.environments) {
      const kind = environmentKindForName(environment);
      if (!kind) continue;
      candidates.push({
        kind,
        priority: 70,
        source: `${reading.name} workflow`,
        evidence: `Workflow “${reading.name}” (${file}) deploys to the “${environment}” environment.`,
        flow: flow({
          readFrom: "workflow",
          workflow: file,
          branch: reading.pushBranches[0] ?? (reading.pushTags.length === 0 ? defaultBranch : null),
          tag: reading.pushTags[0] ?? null,
        }),
      });
    }
    if (reading.environments.length > 0) continue;
    if (reading.pushTags.length > 0 || reading.onRelease) {
      candidates.push({
        kind: "production",
        priority: 65,
        source: `${reading.name} workflow`,
        evidence: reading.pushTags.length
          ? `Workflow “${reading.name}” (${file}) runs when a tag matching ${reading.pushTags.join(", ")} is pushed.`
          : `Workflow “${reading.name}” (${file}) runs when a release is published.`,
        flow: flow({ readFrom: "workflow", workflow: file, tag: reading.pushTags[0] ?? null, branch: defaultBranch }),
      });
      continue;
    }
    const production = reading.pushBranches.find((branch) => DEFAULT_BRANCHES.includes(branch) || branch === defaultBranch);
    if (production) {
      candidates.push({
        kind: "production",
        priority: 55,
        source: `${reading.name} workflow`,
        evidence: `Workflow “${reading.name}” (${file}) deploys on every push to ${production}.`,
        flow: flow({ readFrom: "workflow", workflow: file, branch: production }),
      });
      continue;
    }
    const staging = reading.pushBranches.find((branch) => environmentKindForName(branch) === "staging");
    if (staging) {
      candidates.push({
        kind: "staging",
        priority: 55,
        source: `${reading.name} workflow`,
        evidence: `Workflow “${reading.name}” (${file}) deploys on every push to ${staging}.`,
        flow: flow({ readFrom: "workflow", workflow: file, branch: staging }),
      });
    }
  }

  // 3. Release tags and published releases.
  const releaseTags = signals.tags.filter((tag) => SEMVER_TAG.test(tag.name));
  if (signals.releases.length > 0 || releaseTags.length > 0) {
    const latestTag = signals.releases[0]?.tag ?? releaseTags[0]?.name;
    const prefix = latestTag?.startsWith("v") ? "v*" : "*";
    candidates.push({
      kind: "production",
      priority: signals.releases.length > 0 ? 50 : 40,
      source: signals.releases.length > 0 ? "Published releases" : "Release tags",
      evidence:
        signals.releases.length > 0
          ? `${plural(signals.releases.length, "published release")}, the latest ${latestTag}.`
          : `${plural(releaseTags.length, "version tag")}, the latest ${latestTag}.`,
      flow: flow({ readFrom: "tag", tag: prefix, branch: defaultBranch }),
    });
  }

  // 4. Branch-to-deploy conventions.
  for (const branch of signals.branches) {
    const kind = environmentKindForName(branch);
    if (kind !== "production" && kind !== "staging") continue;
    if (branch === defaultBranch) continue;
    candidates.push({
      kind,
      priority: 30,
      source: "Branch convention",
      evidence: `A long-lived “${branch}” branch exists next to ${defaultBranch}.`,
      flow: flow({ readFrom: "branch", branch }),
    });
  }

  // 5. Hosting config in the repository.
  for (const file of signals.configFiles) {
    const host = HOSTING_CONFIG_FILES[file];
    if (!host) continue;
    candidates.push({
      kind: "production",
      priority: 20,
      source: `${host} config`,
      evidence: `${file} configures ${host} hosting for this repository.`,
      flow: flow({ readFrom: "branch", branch: defaultBranch }),
    });
  }

  const found: DetectedEnvironment[] = [];
  for (const kind of ["production", "staging", "preview"] as const) {
    const of = candidates.filter((candidate) => candidate.kind === kind).sort((a, b) => b.priority - a.priority);
    const primary = of[0];
    if (!primary) continue;
    const evidence = [...new Set(of.map((candidate) => candidate.evidence))];
    const sources = new Set(of.map((candidate) => candidate.source.replace(/ workflow$| config$/, "")));
    const base: EnvironmentConfidence = primary.priority >= 90 ? "high" : primary.priority >= 50 ? "medium" : "low";
    // Two independent signals that agree are worth a step; one signal alone stays where it was.
    const confidence = BY_RANK[Math.min(2, RANK[base] + (sources.size >= 2 && base !== "high" ? 1 : 0))] ?? base;
    found.push({
      name: kind === "production" ? "Production" : kind === "staging" ? "Staging" : "Preview",
      kind,
      url: primary.url ?? of.find((candidate) => candidate.url)?.url ?? null,
      flow: primary.flow,
      confidence,
      source: primary.source,
      evidence,
    });
  }
  return found;
}

/** Whether a tag name matches a release pattern: `v*`, `release-*`, or an exact name. */
export function tagMatches(pattern: string | null | undefined, tag: string): boolean {
  const value = pattern?.trim();
  if (!value) return SEMVER_TAG.test(tag);
  const escaped = value.replace(/[.+?^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*");
  return new RegExp(`^${escaped}$`).test(tag);
}
